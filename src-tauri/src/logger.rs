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
    let _ = crate::util::ensure_private_dir(&logs_dir());
    let sanitized = redact_secrets(msg)
        .replace('\r', "\\r")
        .replace('\n', "\\n");
    let line = format!(
        "{} [{}] [{}] [0x0] {}\n",
        timestamp(),
        level,
        category,
        sanitized
    );
    let path = log_file_path();
    rotate_if_needed(&path);
    #[cfg(unix)]
    let opened = {
        use std::os::unix::fs::OpenOptionsExt;
        OpenOptions::new()
            .create(true)
            .append(true)
            .mode(0o600)
            .open(&path)
    };
    #[cfg(not(unix))]
    let opened = OpenOptions::new().create(true).append(true).open(&path);
    if let Ok(mut f) = opened {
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

fn redact_after_ws_ci(text: &str, prefix: &str, replacement: &str) -> String {
    let lower = text.to_ascii_lowercase();
    let needle = prefix.to_ascii_lowercase();
    let mut out = String::with_capacity(text.len());
    let mut pos = 0;
    while let Some(rel) = lower[pos..].find(&needle) {
        let start = pos + rel;
        let mut after = start + prefix.len();
        out.push_str(&text[pos..start]);
        out.push_str(replacement);
        let ws_len = text[after..]
            .chars()
            .take_while(|c| *c == ' ' || *c == '\t')
            .map(char::len_utf8)
            .sum::<usize>();
        if ws_len > 0 {
            out.push_str(&text[after..after + ws_len]);
            after += ws_len;
        }
        // Preserve opening quote for JSON/KV values such as `"apiKey": "secret"`.
        if let Some(q) = text[after..].chars().next().filter(|c| *c == '"' || *c == '\'') {
            out.push(q);
            after += q.len_utf8();
        }
        out.push_str("***");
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

fn redact_url_userinfo(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut pos = 0;
    while let Some(rel) = text[pos..].find("://") {
        let after_scheme = pos + rel + 3;
        out.push_str(&text[pos..after_scheme]);
        let rest = &text[after_scheme..];
        let end = rest.find(['/', '?', '#', ' ', '"', '\'']).unwrap_or(rest.len());
        let authority = &rest[..end];
        if let Some(at) = authority.rfind('@') {
            out.push_str("***@");
            out.push_str(&authority[at + 1..]);
        } else {
            out.push_str(authority);
        }
        pos = after_scheme + end;
    }
    out.push_str(&text[pos..]);
    out
}

fn redact_secrets(text: &str) -> String {
    let mut s = redact_url_userinfo(text);
    for (prefix, repl) in [
        ("Bearer ", "Bearer "),
        ("Basic ", "Basic "),
        ("x-api-key:", "x-api-key:"),
        ("x-goog-api-key:", "x-goog-api-key:"),
        ("x-amz-security-token:", "x-amz-security-token:"),
        ("authorization:", "authorization:"),
        ("cookie:", "cookie:"),
        ("\"apiKey\":", "\"apiKey\":"),
        ("\"api_key\":", "\"api_key\":"),
        ("\"secretAccessKey\":", "\"secretAccessKey\":"),
    ] {
        s = redact_after_ws_ci(&s, prefix, repl);
    }
    for (prefix, repl) in [
        ("sk-", "sk-***"),
        ("AIza", "AIza***"),
        ("ghp_", "ghp_***"),
        ("gho_", "gho_***"),
        ("github_pat_", "github_pat_***"),
        ("AKIA", "AKIA***"),
        ("ASIA", "ASIA***"),
        ("Credential=", "Credential=***"),
        ("Signature=", "Signature=***"),
        ("api_key=", "api_key=***"),
        ("apikey=", "apikey=***"),
        ("access_token=", "access_token=***"),
        ("passphrase=", "passphrase=***"),
        ("password=", "password=***"),
        ("token=", "token=***"),
        ("secret=", "secret=***"),
        ("key=", "key=***"),
    ] {
        s = redact_prefix_ci(&s, prefix, repl);
    }
    s
}
