use crate::paths::{log_file_path, logs_dir};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::sync::Mutex;

static LOG_LOCK: Mutex<()> = Mutex::new(());

const MAX_FILE_BYTES: u64 = 5 * 1024 * 1024;
const MAX_BACKUPS: u32 = 5;

fn timestamp() -> String {
    chrono::Local::now()
        .format("%Y-%m-%d %H:%M:%S%.3f")
        .to_string()
}

fn rotate_if_needed(path: &PathBuf) {
    let over = fs::metadata(path)
        .map(|m| m.len() >= MAX_FILE_BYTES)
        .unwrap_or(false);
    if !over {
        return;
    }
    let with_suffix = |i: u32| PathBuf::from(format!("{}.{}", path.display(), i));
    let _ = fs::remove_file(with_suffix(MAX_BACKUPS));
    for i in (1..MAX_BACKUPS).rev() {
        let src = with_suffix(i);
        if src.exists() {
            let _ = fs::remove_file(with_suffix(i + 1));
            let _ = fs::rename(&src, with_suffix(i + 1));
        }
    }
    let _ = fs::remove_file(with_suffix(1));
    let _ = fs::rename(path, with_suffix(1));
}

pub fn log(category: &str, level: &str, msg: &str) {
    let _guard = LOG_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _ = fs::create_dir_all(logs_dir());
    let line = format!(
        "{} [{}] [{}] [0x0] {}\n",
        timestamp(),
        level,
        category,
        redact_secrets(msg)
    );
    let path = log_file_path();
    rotate_if_needed(&path);
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(&path) {
        let _ = f.write_all(line.as_bytes());
    }
    #[cfg(debug_assertions)]
    {
        print!("{}", line);
    }
}

pub fn info(category: &str, msg: &str) {
    log(category, "INFO ", msg);
}

pub fn warn(category: &str, msg: &str) {
    log(category, "WARN ", msg);
}

fn is_token_delim(c: char) -> bool {
    c.is_whitespace()
        || matches!(
            c,
            '"' | '\'' | '&' | ',' | ';' | ')' | ']' | '}' | '<' | '>'
        )
}

fn redact_prefix_ci(text: &str, prefix: &str, replacement: &str) -> String {
    let lower = text.to_ascii_lowercase();
    let needle = prefix.to_ascii_lowercase();
    let mut out = String::with_capacity(text.len());
    let mut pos = 0;
    while let Some(rel) = lower[pos..].find(&needle) {
        let start = pos + rel;
        let after = start + prefix.len();
        out.push_str(&text[pos..start]);
        out.push_str(replacement);
        let rest = &text[after..];
        match rest.find(is_token_delim) {
            Some(end) => pos = after + end,
            None => {
                pos = text.len();
                break;
            }
        }
    }
    out.push_str(&text[pos..]);
    out
}

fn redact_secrets(text: &str) -> String {
    let s = redact_prefix_ci(text, "Bearer ", "Bearer ***");
    let s = redact_prefix_ci(&s, "sk-", "sk-***");
    let s = redact_prefix_ci(&s, "api_key=", "api_key=***");
    let s = redact_prefix_ci(&s, "apikey=", "apikey=***");
    redact_prefix_ci(&s, "key=", "key=***")
}
