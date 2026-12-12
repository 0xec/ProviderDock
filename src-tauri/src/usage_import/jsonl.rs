//! 跨平台 JSONL / 本地文件发现与增量读取公共工具。

use chrono::{Local, TimeZone};
use serde_json::Value;
use std::ffi::OsString;
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// 单行 JSONL 读取上限（16 MB），防止异常超大行导致内存暴涨。
#[allow(dead_code)]
pub const MAX_LINE_BYTES: usize = 16 * 1024 * 1024;

/// 发现的本地数据文件及其元数据。
#[allow(dead_code)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiscoveredFile {
    pub path: PathBuf,
    pub mtime_ms: i64,
    pub size: i64,
}

/// 增量读取 JSONL 的结果。
#[allow(dead_code)]
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct JsonlReadResult {
    /// 本次读取到的完整行（不含末尾换行符）。
    pub lines: Vec<String>,
    /// 推进后的字节偏移（若文件末尾存在未换行半行，停留在半行起始处）。
    pub new_offset: i64,
    /// 当前文件大小（字节）。
    pub file_size: i64,
    /// 当前文件修改时间（毫秒时间戳）。
    pub mtime_ms: i64,
    /// 是否因文件截断/轮转而从偏移 0 重新读取。
    pub truncated: bool,
}

fn system_time_to_ms(t: SystemTime) -> i64 {
    match t.duration_since(UNIX_EPOCH) {
        Ok(d) => d.as_millis() as i64,
        Err(e) => -(e.duration().as_millis() as i64),
    }
}

/// 获取路径的 `(mtime_ms, file_size)`；路径不存在或无法 stat 时返回 `None`。
#[allow(dead_code)]
pub fn path_mtime_size(path: &Path) -> Option<(i64, i64)> {
    let meta = fs::metadata(path).ok()?;
    let mtime_ms = meta.modified().ok().map(system_time_to_ms).unwrap_or(0);
    let size = meta.len() as i64;
    Some((mtime_ms, size))
}

/// 计算 SQLite 数据库主文件与其 `-wal` / `-shm` 附属文件的联合指纹 `(max_mtime_ms, total_size)`。
///
/// 在 WAL 模式下，写入可能仅落在 `-wal` 中而主库文件大小不变，合并检查可避免漏扫。
#[allow(dead_code)]
pub fn wal_combined_fingerprint(db_path: &Path) -> Option<(i64, i64)> {
    let (db_mtime, db_size) = path_mtime_size(db_path)?;
    let mut max_mtime = db_mtime;
    let mut total_size = db_size;

    for suffix in ["-wal", "-shm"] {
        let mut os: OsString = db_path.as_os_str().to_os_string();
        os.push(suffix);
        let sidecar = PathBuf::from(os);
        if let Some((m, s)) = path_mtime_size(&sidecar) {
            if m > max_mtime {
                max_mtime = m;
            }
            total_size = total_size.saturating_add(s);
        }
    }

    Some((max_mtime, total_size))
}

/// 跨平台递归发现目录中的文件：
/// - 跳过符号链接，防止循环引用死循环；
/// - 若 `extensions` 非空，仅保留指定扩展名（大小写不敏感，如 `&["jsonl"]`）；
/// - 若 `min_mtime_ms` 为 `Some(t)`，预剪枝掉 `mtime_ms < t` 的旧文件。
#[allow(dead_code)]
pub fn discover_files(
    root: &Path,
    extensions: &[&str],
    min_mtime_ms: Option<i64>,
) -> Vec<DiscoveredFile> {
    if !root.exists() {
        return Vec::new();
    }

    let mut out = Vec::new();
    let mut stack = vec![root.to_path_buf()];

    while let Some(dir) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            if ft.is_symlink() {
                continue;
            }
            let path = entry.path();
            if ft.is_dir() {
                stack.push(path);
                continue;
            }
            if !ft.is_file() {
                continue;
            }
            if !extensions.is_empty() {
                let ext_ok = path
                    .extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|ext| extensions.iter().any(|want| ext.eq_ignore_ascii_case(want)));
                if !ext_ok {
                    continue;
                }
            }
            let Some((mtime_ms, size)) = path_mtime_size(&path) else {
                continue;
            };
            if let Some(min_ms) = min_mtime_ms {
                if mtime_ms < min_ms {
                    continue;
                }
            }
            out.push(DiscoveredFile {
                path,
                mtime_ms,
                size,
            });
        }
    }

    out.sort_by(|a, b| a.mtime_ms.cmp(&b.mtime_ms).then_with(|| a.path.cmp(&b.path)));
    out
}

/// 从 `prev_offset` 开始增量读取 JSONL 文件：
/// - 仅处理以 `\n` 结尾的完整行，文件末尾未换行的半行会保留到下次扫描；
/// - 单行超过 `MAX_LINE_BYTES`（16 MB）时跳过该行内容但继续推进偏移；
/// - 若 `file_size < prev_offset`（文件被截断或轮转），自动重置偏移为 0 重读。
#[allow(dead_code)]
pub fn read_new_lines(path: &Path, prev_offset: i64) -> std::io::Result<JsonlReadResult> {
    let mut file = File::open(path)?;
    let meta = file.metadata()?;
    let file_size = meta.len() as i64;
    let mtime_ms = meta.modified().ok().map(system_time_to_ms).unwrap_or(0);

    let mut start_offset = prev_offset.max(0);
    let mut truncated = false;
    if file_size < start_offset {
        start_offset = 0;
        truncated = true;
    }

    if file_size == start_offset {
        return Ok(JsonlReadResult {
            lines: Vec::new(),
            new_offset: start_offset,
            file_size,
            mtime_ms,
            truncated,
        });
    }

    file.seek(SeekFrom::Start(start_offset as u64))?;
    let mut reader = BufReader::with_capacity(64 * 1024, file);
    let mut current_offset = start_offset as u64;
    let mut pending_line_bytes = 0u64;
    let mut lines = Vec::new();
    let mut line_buf: Vec<u8> = Vec::new();
    let mut over_limit = false;

    loop {
        let available = reader.fill_buf()?;
        if available.is_empty() {
            // 到达 EOF：若存在未换行的半行，不推进 current_offset，留待下次完整写入后再读。
            break;
        }
        if let Some(nl_pos) = available.iter().position(|&b| b == b'\n') {
            let take_len = nl_pos + 1;
            if !over_limit && line_buf.len() + nl_pos <= MAX_LINE_BYTES {
                line_buf.extend_from_slice(&available[..nl_pos]);
                if line_buf.last() == Some(&b'\r') {
                    line_buf.pop();
                }
                if !line_buf.is_empty() {
                    let text = String::from_utf8_lossy(&line_buf).into_owned();
                    if !text.trim().is_empty() {
                        lines.push(text);
                    }
                }
            }
            line_buf.clear();
            over_limit = false;
            reader.consume(take_len);
            current_offset += pending_line_bytes + take_len as u64;
            pending_line_bytes = 0;
        } else {
            let avail_len = available.len();
            if !over_limit {
                if line_buf.len() + avail_len <= MAX_LINE_BYTES {
                    line_buf.extend_from_slice(available);
                } else {
                    over_limit = true;
                    line_buf.clear();
                }
            }
            reader.consume(avail_len);
            pending_line_bytes += avail_len as u64;
        }
    }

    Ok(JsonlReadResult {
        lines,
        new_offset: current_offset as i64,
        file_size,
        mtime_ms,
        truncated,
    })
}

fn normalize_epoch_i64(raw: i64) -> Option<i64> {
    if raw <= 0 {
        return None;
    }
    if raw < 1_000_000_000_000 {
        // 秒
        Some(raw.saturating_mul(1000))
    } else if raw < 1_000_000_000_000_000 {
        // 毫秒
        Some(raw)
    } else if raw < 1_000_000_000_000_000_000 {
        // 微秒
        Some(raw / 1000)
    } else {
        // 纳秒
        Some(raw / 1_000_000)
    }
}

/// 解析多种格式的时间戳字符串（RFC3339、常见 ISO/本地日期时间、纯数字 epoch）为毫秒时间戳。
#[allow(dead_code)]
pub fn parse_timestamp_str_ms(raw: &str) -> Option<i64> {
    let s = raw.trim();
    if s.is_empty() {
        return None;
    }
    if let Ok(n) = s.parse::<i64>() {
        return normalize_epoch_i64(n);
    }
    if let Ok(f) = s.parse::<f64>() {
        if f.is_finite() && f > 0.0 {
            if f < 1e12 {
                return Some((f * 1000.0).round() as i64);
            }
            return normalize_epoch_i64(f.round() as i64);
        }
    }
    if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(s) {
        return Some(dt.timestamp_millis());
    }
    for fmt in [
        "%Y-%m-%dT%H:%M:%S%.fZ",
        "%Y-%m-%dT%H:%M:%SZ",
        "%Y-%m-%d %H:%M:%S%.fZ",
        "%Y-%m-%d %H:%M:%SZ",
    ] {
        if let Ok(ndt) = chrono::NaiveDateTime::parse_from_str(s, fmt) {
            return Some(ndt.and_utc().timestamp_millis());
        }
    }
    for fmt in [
        "%Y-%m-%dT%H:%M:%S%.f%z",
        "%Y-%m-%dT%H:%M:%S%z",
        "%Y-%m-%d %H:%M:%S%.f%z",
        "%Y-%m-%d %H:%M:%S%z",
    ] {
        if let Ok(dt) = chrono::DateTime::parse_from_str(s, fmt) {
            return Some(dt.timestamp_millis());
        }
    }
    for fmt in [
        "%Y-%m-%d %H:%M:%S%.f",
        "%Y-%m-%d %H:%M:%S",
        "%Y-%m-%dT%H:%M:%S%.f",
        "%Y-%m-%dT%H:%M:%S",
    ] {
        if let Ok(ndt) = chrono::NaiveDateTime::parse_from_str(s, fmt) {
            let local_dt = Local
                .from_local_datetime(&ndt)
                .earliest()
                .or_else(|| Local.from_local_datetime(&ndt).latest());
            if let Some(dt) = local_dt {
                return Some(dt.timestamp_millis());
            }
        }
    }
    None
}

/// 通用 JSON 时间戳解析（支持数字秒/毫秒/微秒/纳秒、浮点秒及 ISO/本地时间字符串）。
#[allow(dead_code)]
pub fn parse_timestamp_ms(val: &Value) -> Option<i64> {
    if let Some(n) = val.as_i64() {
        return normalize_epoch_i64(n);
    }
    if let Some(u) = val.as_u64() {
        return normalize_epoch_i64(u.min(i64::MAX as u64) as i64);
    }
    if let Some(f) = val.as_f64() {
        if f.is_finite() && f > 0.0 {
            if f < 1e12 {
                return Some((f * 1000.0).round() as i64);
            }
            return normalize_epoch_i64(f.round() as i64);
        }
        return None;
    }
    if let Some(s) = val.as_str() {
        return parse_timestamp_str_ms(s);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::io::Write;

    fn temp_test_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "providerdock-jsonl-test-{}-{}-{}",
            name,
            std::process::id(),
            chrono::Local::now().timestamp_nanos_opt().unwrap_or(0)
        ));
        let _ = fs::create_dir_all(&dir);
        dir
    }

    #[test]
    fn incremental_read_preserves_partial_line_and_handles_truncation() {
        let dir = temp_test_dir("inc");
        let file_path = dir.join("session.jsonl");

        // 1. 写入两行，第二行缺少换行符（半行）
        fs::write(&file_path, "{\"id\":1}\n{\"id\":2").unwrap();
        let r1 = read_new_lines(&file_path, 0).unwrap();
        assert_eq!(r1.lines, vec!["{\"id\":1}"]);
        assert_eq!(r1.new_offset, 9);
        assert!(!r1.truncated);

        // 2. 补全第二行换行，并追加第三行
        {
            let mut f = fs::OpenOptions::new().append(true).open(&file_path).unwrap();
            f.write_all(b"}\n{\"id\":3}\n").unwrap();
        }
        let r2 = read_new_lines(&file_path, r1.new_offset).unwrap();
        assert_eq!(r2.lines, vec!["{\"id\":2}", "{\"id\":3}"]);
        assert_eq!(r2.new_offset, 27);
        assert!(!r2.truncated);

        // 3. 文件大小未变时无新增行
        let r3 = read_new_lines(&file_path, r2.new_offset).unwrap();
        assert!(r3.lines.is_empty());
        assert_eq!(r3.new_offset, r2.new_offset);

        // 4. 文件截断缩小后从 0 重读
        fs::write(&file_path, "{\"id\":99}\n").unwrap();
        let r4 = read_new_lines(&file_path, r2.new_offset).unwrap();
        assert!(r4.truncated);
        assert_eq!(r4.lines, vec!["{\"id\":99}"]);
        assert_eq!(r4.new_offset, 10);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn oversized_line_over_16mb_is_skipped_without_stalling() {
        let dir = temp_test_dir("oversize");
        let file_path = dir.join("big.jsonl");
        {
            let mut f = File::create(&file_path).unwrap();
            f.write_all(b"{\"ok\":1}\n").unwrap();
            let big = vec![b'a'; MAX_LINE_BYTES + 128];
            f.write_all(&big).unwrap();
            f.write_all(b"\n{\"ok\":2}\n").unwrap();
        }
        let res = read_new_lines(&file_path, 0).unwrap();
        assert_eq!(res.lines, vec!["{\"ok\":1}", "{\"ok\":2}"]);
        assert_eq!(res.new_offset, res.file_size);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn discover_files_filters_extensions_and_skips_symlinks() {
        let dir = temp_test_dir("discover");
        let sub = dir.join("nested");
        fs::create_dir_all(&sub).unwrap();
        let keep = sub.join("log.jsonl");
        let skip = sub.join("note.txt");
        fs::write(&keep, "{}\n").unwrap();
        fs::write(&skip, "hi\n").unwrap();

        #[cfg(unix)]
        {
            let _ = std::os::unix::fs::symlink(&dir, sub.join("loop_link"));
        }

        let found = discover_files(&dir, &["jsonl"], None);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].path, keep);

        // mtime 剪枝：传入未来的 min_mtime_ms 应全部剪枝
        let future_ms = chrono::Local::now().timestamp_millis() + 60_000;
        let pruned = discover_files(&dir, &["jsonl"], Some(future_ms));
        assert!(pruned.is_empty());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn wal_fingerprint_and_timestamp_parsing() {
        let dir = temp_test_dir("wal");
        let db_file = dir.join("store.db");
        fs::write(&db_file, b"sqlite").unwrap();
        let (m1, s1) = wal_combined_fingerprint(&db_file).unwrap();
        assert_eq!(s1, 6);

        let mut wal_os = db_file.as_os_str().to_os_string();
        wal_os.push("-wal");
        fs::write(PathBuf::from(wal_os), b"wal-bytes").unwrap();
        let (m2, s2) = wal_combined_fingerprint(&db_file).unwrap();
        assert!(m2 >= m1);
        assert_eq!(s2, 15);

        assert_eq!(parse_timestamp_ms(&json!(1_700_000_000)), Some(1_700_000_000_000));
        assert_eq!(
            parse_timestamp_ms(&json!(1_700_000_000_123i64)),
            Some(1_700_000_000_123)
        );
        assert_eq!(
            parse_timestamp_ms(&json!(1_700_000_000_123_456i64)),
            Some(1_700_000_000_123)
        );
        assert_eq!(
            parse_timestamp_ms(&json!("2026-01-02T03:04:05Z")),
            Some(1_767_323_045_000)
        );

        let _ = fs::remove_dir_all(&dir);
    }
}
