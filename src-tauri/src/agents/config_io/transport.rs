//! Transport string parsing shared by Agent config writers.

pub fn extract_http_url(transport: &str) -> String {
    let trimmed = transport.trim();
    let lower = trimmed.to_ascii_lowercase();
    let http_idx = lower.find("http://");
    let https_idx = lower.find("https://");
    let chosen = match (http_idx, https_idx) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (Some(a), None) => Some(a),
        (None, Some(b)) => Some(b),
        (None, None) => None,
    };
    if let Some(idx) = chosen {
        trimmed[idx..].trim().to_string()
    } else {
        trimmed.to_string()
    }
}

pub fn parse_shell_args(input: &str) -> Vec<String> {
    let mut args = Vec::new();
    let mut cur = String::new();
    let mut in_single = false;
    let mut in_double = false;
    let mut has_token = false;
    let mut chars = input.chars().peekable();

    while let Some(c) = chars.next() {
        if in_single {
            if c == '\'' {
                in_single = false;
            } else {
                cur.push(c);
            }
            has_token = true;
            continue;
        }
        if in_double {
            if c == '"' {
                in_double = false;
            } else if c == '\\' {
                // 只把 \" 和 \\ 视为转义，其余反斜杠按原样保留（Windows 路径）。
                match chars.peek().copied() {
                    Some('"') | Some('\\') => cur.push(chars.next().unwrap()),
                    _ => cur.push('\\'),
                }
            } else {
                cur.push(c);
            }
            has_token = true;
            continue;
        }
        match c {
            '\\' => {
                match chars.peek().copied() {
                    Some('\\') | Some('"') | Some('\'') => cur.push(chars.next().unwrap()),
                    Some(c) if c.is_whitespace() => cur.push(chars.next().unwrap()),
                    _ => cur.push('\\'),
                }
                has_token = true;
            }
            '\'' => {
                in_single = true;
                has_token = true;
            }
            '"' => {
                in_double = true;
                has_token = true;
            }
            c if c.is_whitespace() => {
                if has_token {
                    args.push(std::mem::take(&mut cur));
                    has_token = false;
                }
            }
            _ => {
                cur.push(c);
                has_token = true;
            }
        }
    }
    if has_token {
        args.push(cur);
    }
    args
}

pub fn join_shell_args(parts: &[String]) -> String {
    parts
        .iter()
        .map(|arg| {
            let needs_quote = arg.is_empty()
                || arg
                    .chars()
                    .any(|c| c.is_whitespace() || c == '"' || c == '\'');
            if !needs_quote {
                return arg.clone();
            }
            let mut out = String::with_capacity(arg.len() + 2);
            out.push('"');
            let mut chars = arg.chars().peekable();
            while let Some(c) = chars.next() {
                match c {
                    '"' => out.push_str("\\\""),
                    '\\' => match chars.peek().copied() {
                        Some('"') | Some('\\') => out.push_str("\\\\"),
                        None => out.push_str("\\\\"),
                        _ => out.push('\\'),
                    },
                    _ => out.push(c),
                }
            }
            out.push('"');
            out
        })
        .collect::<Vec<_>>()
        .join(" ")
}

pub fn is_remote_mcp_transport(transport: &str) -> bool {
    let lower = transport.trim().to_ascii_lowercase();
    lower.starts_with("http://")
        || lower.starts_with("https://")
        || lower.starts_with("sse ")
        || lower.starts_with("sse:")
}
