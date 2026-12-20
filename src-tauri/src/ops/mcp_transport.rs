//! Shared MCP transport, bounded I/O, SSE framing, and diagnostic helpers.
//! Extracted from `mcp_bridge` and `mcp_probe` to break their mutual dependency.

use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncRead, BufReader};

pub(crate) const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_REDIRECTS: usize = 5;

pub(crate) fn same_origin(a: &reqwest::Url, b: &reqwest::Url) -> bool {
    a.scheme().eq_ignore_ascii_case(b.scheme())
        && a.host_str()
            .zip(b.host_str())
            .is_some_and(|(ha, hb)| ha.eq_ignore_ascii_case(hb))
        && a.port_or_known_default() == b.port_or_known_default()
        && b.username().is_empty()
        && b.password().is_none()
}


pub(crate) fn sanitize_reqwest_error(err: reqwest::Error) -> String {
    err.without_url().to_string()
}

pub(crate) fn build_http_client(base_url: &reqwest::Url) -> Result<reqwest::Client, String> {
    let origin_url = base_url.clone();
    let policy = reqwest::redirect::Policy::custom(move |attempt| {
        if attempt.previous().len() >= MAX_REDIRECTS {
            return attempt.error(std::io::Error::other("too many redirects"));
        }
        if !same_origin(&origin_url, attempt.url()) {
            return attempt.error(std::io::Error::other("cross-origin redirect rejected"));
        }
        attempt.follow()
    });

    reqwest::Client::builder()
        .connect_timeout(CONNECT_TIMEOUT)
        .redirect(policy)
        .build()
        .map_err(|e| format!("创建 HTTP 客户端失败: {}", sanitize_reqwest_error(e)))
}

pub(crate) async fn read_http_bytes_bounded(
    mut resp: reqwest::Response,
    max_bytes: usize,
) -> Result<Vec<u8>, String> {
    if let Some(len) = resp.content_length() {
        if len > max_bytes as u64 {
            return Err(format!("响应体超过 {} 字节限制", max_bytes));
        }
    }
    let mut out = Vec::new();
    while let Some(chunk) = resp
        .chunk()
        .await
        .map_err(|e| format!("读取响应失败: {}", sanitize_reqwest_error(e)))?
    {
        if out.len().saturating_add(chunk.len()) > max_bytes {
            return Err(format!("响应体超过 {} 字节限制", max_bytes));
        }
        out.extend_from_slice(&chunk);
    }
    Ok(out)
}

pub(crate) enum LineRead {
    Eof,
    TooLarge,
    Line(Vec<u8>),
}

pub(crate) async fn read_bounded_line<R: AsyncRead + Unpin>(
    reader: &mut BufReader<R>,
    max_bytes: usize,
) -> std::io::Result<LineRead> {
    let mut buf = Vec::new();
    let mut oversized = false;

    loop {
        let available = reader.fill_buf().await?;
        if available.is_empty() {
            if oversized {
                return Ok(LineRead::TooLarge);
            }
            if buf.is_empty() {
                return Ok(LineRead::Eof);
            }
            if buf.last() == Some(&b'\r') {
                buf.pop();
            }
            return Ok(LineRead::Line(buf));
        }

        if let Some(pos) = available.iter().position(|&b| b == b'\n') {
            if !oversized {
                if buf.len().saturating_add(pos) > max_bytes {
                    oversized = true;
                    buf.clear();
                } else {
                    buf.extend_from_slice(&available[..pos]);
                }
            }
            reader.consume(pos + 1);
            if oversized {
                return Ok(LineRead::TooLarge);
            }
            if buf.last() == Some(&b'\r') {
                buf.pop();
            }
            return Ok(LineRead::Line(buf));
        }

        let len = available.len();
        if !oversized {
            if buf.len().saturating_add(len) > max_bytes {
                oversized = true;
                buf.clear();
            } else {
                buf.extend_from_slice(available);
            }
        }
        reader.consume(len);
    }
}

pub(crate) const DEFAULT_MAX_SSE_EVENT_BYTES: usize = 16 * 1024 * 1024;

pub(crate) struct SseBuffer {
    buf: Vec<u8>,
    pending_cr: bool,
    first_line_done: bool,
    current_event: String,
    current_data: Vec<String>,
    current_event_bytes: usize,
    max_event_bytes: usize,
}

impl Default for SseBuffer {
    fn default() -> Self {
        Self::with_max_event_bytes(DEFAULT_MAX_SSE_EVENT_BYTES)
    }
}

impl SseBuffer {
    pub(crate) fn with_max_event_bytes(max_event_bytes: usize) -> Self {
        Self {
            buf: Vec::new(),
            pending_cr: false,
            first_line_done: false,
            current_event: String::new(),
            current_data: Vec::new(),
            current_event_bytes: 0,
            max_event_bytes,
        }
    }

    fn process_line(
        &mut self,
        mut line: String,
        events: &mut Vec<(String, String)>,
    ) -> Result<(), String> {
        if !self.first_line_done {
            self.first_line_done = true;
            if let Some(stripped) = line.strip_prefix('\u{feff}') {
                line = stripped.to_string();
            }
        }
        if line.is_empty() {
            if !self.current_data.is_empty() {
                let ev_name = if self.current_event.is_empty() {
                    "message".to_string()
                } else {
                    std::mem::take(&mut self.current_event)
                };
                let data = std::mem::take(&mut self.current_data).join("\n");
                self.current_event_bytes = 0;
                events.push((ev_name, data));
            } else {
                self.current_event.clear();
                self.current_event_bytes = 0;
            }
            return Ok(());
        }
        if line.starts_with(':') {
            return Ok(());
        }
        if let Some(rest) = line.strip_prefix("event:") {
            let ev = rest.trim().to_string();
            self.current_event_bytes = self.current_event_bytes.saturating_add(ev.len());
            if self.current_event_bytes > self.max_event_bytes {
                self.reset_state();
                return Err(format!(
                    "SSE 事件大小超过上限（{} 字节）",
                    self.max_event_bytes
                ));
            }
            self.current_event = ev;
        } else if let Some(rest) = line.strip_prefix("data:") {
            let d = rest.strip_prefix(' ').unwrap_or(rest).to_string();
            let add_bytes = d.len() + usize::from(!self.current_data.is_empty());
            self.current_event_bytes = self.current_event_bytes.saturating_add(add_bytes);
            if self.current_event_bytes > self.max_event_bytes {
                self.reset_state();
                return Err(format!(
                    "SSE 事件大小超过上限（{} 字节）",
                    self.max_event_bytes
                ));
            }
            self.current_data.push(d);
        }
        Ok(())
    }

    fn reset_state(&mut self) {
        self.buf.clear();
        self.pending_cr = false;
        self.current_event.clear();
        self.current_data.clear();
        self.current_event_bytes = 0;
    }

    pub(crate) fn push_bytes(&mut self, bytes: &[u8]) -> Result<Vec<(String, String)>, String> {
        let mut events = Vec::new();
        let mut idx = 0;

        if self.pending_cr {
            self.pending_cr = false;
            if bytes.first() == Some(&b'\n') {
                idx = 1;
            }
        }

        while idx < bytes.len() {
            let rem = &bytes[idx..];
            if let Some(pos) = rem.iter().position(|&b| b == b'\n' || b == b'\r') {
                let seg = &rem[..pos];
                if self.buf.len().saturating_add(seg.len()) > self.max_event_bytes {
                    self.reset_state();
                    return Err(format!(
                        "SSE 单行大小超过上限（{} 字节）",
                        self.max_event_bytes
                    ));
                }
                self.buf.extend_from_slice(seg);
                let raw_line = std::mem::take(&mut self.buf);
                let line = String::from_utf8_lossy(&raw_line).into_owned();
                let delim = rem[pos];
                idx += pos + 1;
                if delim == b'\r' {
                    if idx < bytes.len() {
                        if bytes[idx] == b'\n' {
                            idx += 1;
                        }
                    } else {
                        self.pending_cr = true;
                    }
                }
                self.process_line(line, &mut events)?;
            } else {
                if self.buf.len().saturating_add(rem.len()) > self.max_event_bytes {
                    self.reset_state();
                    return Err(format!(
                        "SSE 单行大小超过上限（{} 字节）",
                        self.max_event_bytes
                    ));
                }
                self.buf.extend_from_slice(rem);
                break;
            }
        }

        Ok(events)
    }
}


pub(crate) fn compact_snippet(s: &str) -> String {
    let single_line = s
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join(" | ");
    let mut out = String::new();
    for ch in single_line.chars().take(180) {
        out.push(ch);
    }
    if single_line.chars().count() > 180 {
        out.push_str("...");
    }
    out
}
