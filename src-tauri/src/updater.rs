use serde::Serialize;
use std::cmp::Ordering;
use std::sync::OnceLock;
use std::time::Duration;
use tauri::Emitter;
use tauri::Manager;

const REPO_OWNER: &str = "0xec";
const REPO_NAME: &str = "ProviderDock";
const MAX_FEED_BYTES: usize = 1024 * 1024;

fn shared_updater_client() -> &'static reqwest::Client {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(10))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new())
    })
}

fn is_valid_release_url(url: &str) -> bool {
    let Ok(parsed) = reqwest::Url::parse(url) else {
        return false;
    };
    let expected_prefix = format!("/{REPO_OWNER}/{REPO_NAME}/releases/");
    parsed.scheme() == "https"
        && parsed.host_str().is_some_and(|h| h.eq_ignore_ascii_case("github.com"))
        && parsed.username().is_empty()
        && parsed.password().is_none()
        && parsed.path().starts_with(&expected_prefix)
}

#[derive(Debug, Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct UpdateInfo {
    pub current_version: String,
    pub latest_version: String,
    pub download_url: String,
    pub has_update: bool,
}

fn extract_tag_from_release_url(url: &str) -> Option<String> {
    let (_, after) = url.split_once("/releases/tag/")?;
    let tag = after.split(['?', '#']).next().unwrap_or(after).trim();
    if tag.is_empty() {
        None
    } else {
        Some(tag.to_string())
    }
}

/// Extract the tag name and release URL of the newest entry from a
/// GitHub releases Atom feed. The feed is served from github.com and is
/// not subject to the REST API's per-IP rate limit.
fn parse_latest_release(xml: &str) -> Option<(String, String)> {
    let first_entry = xml.split("<entry>").nth(1)?;
    let title = extract_tag_content(first_entry, "title");
    for line in first_entry.lines() {
        let Some(rest) = line.trim_start().strip_prefix("<link") else {
            continue;
        };
        let Some(href_rest) = rest.find("href=\"").map(|pos| &rest[pos + 6..]) else {
            continue;
        };
        let Some(end) = href_rest.find('"') else {
            continue;
        };
        let url = href_rest[..end].to_string();
        if !is_valid_release_url(&url) {
            continue;
        }
        let tag = extract_tag_from_release_url(&url).or(title)?;
        return Some((tag, url));
    }
    None
}

fn extract_tag_content(xml: &str, tag: &str) -> Option<String> {
    let open = xml.find(&format!("<{tag}>"))? + tag.len() + 2;
    let rest = &xml[open..];
    let close = rest.find(&format!("</{tag}>"))?;
    Some(rest[..close].to_string())
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct SemVer {
    major: u64,
    minor: u64,
    patch: u64,
    prerelease: Vec<String>,
}

fn cmp_prerelease_ident(a: &str, b: &str) -> Ordering {
    match (a.parse::<u64>(), b.parse::<u64>()) {
        (Ok(na), Ok(nb)) => na.cmp(&nb),
        (Ok(_), Err(_)) => Ordering::Less,
        (Err(_), Ok(_)) => Ordering::Greater,
        (Err(_), Err(_)) => a.cmp(b),
    }
}

impl Ord for SemVer {
    fn cmp(&self, other: &Self) -> Ordering {
        (self.major, self.minor, self.patch)
            .cmp(&(other.major, other.minor, other.patch))
            .then_with(|| match (self.prerelease.is_empty(), other.prerelease.is_empty()) {
                (true, true) => Ordering::Equal,
                (true, false) => Ordering::Greater,
                (false, true) => Ordering::Less,
                (false, false) => {
                    for (a, b) in self.prerelease.iter().zip(other.prerelease.iter()) {
                        let ord = cmp_prerelease_ident(a, b);
                        if ord != Ordering::Equal {
                            return ord;
                        }
                    }
                    self.prerelease.len().cmp(&other.prerelease.len())
                }
            })
    }
}

impl PartialOrd for SemVer {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

fn parse_version(tag: &str) -> Option<SemVer> {
    tag.split(|c: char| c.is_whitespace() || c == '(' || c == ')')
        .find_map(|tok| {
            let trimmed = tok.trim_start_matches(['v', 'V']);
            let no_build = trimmed.split_once('+').map(|(v, _)| v).unwrap_or(trimmed);
            let (core, pre_raw) = match no_build.split_once('-') {
                Some((c, p)) => (c, p),
                None => (no_build, ""),
            };
            let mut parts = core.split('.');
            let major = parts.next()?.parse::<u64>().ok()?;
            let minor = parts.next()?.parse::<u64>().ok()?;
            let patch = parts.next()?.parse::<u64>().ok()?;
            let prerelease = if pre_raw.is_empty() {
                Vec::new()
            } else {
                pre_raw.split('.').map(String::from).collect()
            };
            Some(SemVer {
                major,
                minor,
                patch,
                prerelease,
            })
        })
}

fn is_newer(latest: &str, current: &str) -> bool {
    match (parse_version(latest), parse_version(current)) {
        (Some(lv), Some(cv)) => lv > cv,
        _ => false,
    }
}

pub async fn check_latest_version(current_version: &str) -> Option<UpdateInfo> {
    let url = format!(
        "https://github.com/{}/{}/releases.atom",
        REPO_OWNER, REPO_NAME
    );

    let mut resp = shared_updater_client()
        .get(&url)
        .header("User-Agent", "ProviderDock")
        .send()
        .await
        .ok()?;

    if !resp.status().is_success() {
        return None;
    }
    if let Some(len) = resp.content_length() {
        if len > MAX_FEED_BYTES as u64 {
            return None;
        }
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = resp.chunk().await.ok()? {
        if bytes.len().saturating_add(chunk.len()) > MAX_FEED_BYTES {
            return None;
        }
        bytes.extend_from_slice(&chunk);
    }

    let body = String::from_utf8(bytes).ok()?;
    let (latest_tag, download_url) = parse_latest_release(&body)?;

    Some(UpdateInfo {
        current_version: current_version.to_string(),
        latest_version: latest_tag.clone(),
        download_url,
        has_update: is_newer(&latest_tag, current_version),
    })
}

pub fn spawn_check(app: tauri::AppHandle) {
    tauri::async_runtime::spawn(async move {
        let current = app.package_info().version.to_string();
        tokio::time::sleep(std::time::Duration::from_secs(3)).await;
        let mut last_notified: Option<String> = None;
        loop {
            if let Some(info) = check_latest_version(&current).await {
                if info.has_update {
                    if let Some(state) = app.try_state::<crate::state::AppState>() {
                        state.set_available_update(Some(info.clone()));
                    }
                    if last_notified.as_deref() != Some(info.latest_version.as_str()) {
                        last_notified = Some(info.latest_version.clone());
                        if let Some(win) = app.get_webview_window("main") {
                            let _ = win.emit("update-available", &info);
                        }
                    }
                }
            }
            tokio::time::sleep(std::time::Duration::from_secs(3600)).await;
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_latest_release_from_atom_feed() {
        let xml = r#"<?xml version="1.0" encoding="utf-8"?>
<feed xmlns="http://www.w3.org/2005/Atom">
  <title>Releases</title>
  <entry>
    <id>tag:github.com,2008:Repository/1487341769/v0.5.0</id>
    <updated>2026-12-16T14:49:53Z</updated>
    <link rel="alternate" type="text/html" href="https://github.com/0xec/ProviderDock/releases/tag/v0.5.0"/>
    <title>v0.5.0</title>
    <content type="html">&lt;h3&gt;Notes&lt;/h3&gt;</content>
  </entry>
  <entry>
    <id>tag:github.com,2008:Repository/1487341769/v0.4.0</id>
    <link rel="alternate" type="text/html" href="https://github.com/0xec/ProviderDock/releases/tag/v0.4.0"/>
    <title>v0.4.0</title>
  </entry>
</feed>"#;
        let (tag, url) = parse_latest_release(xml).expect("parse");
        assert_eq!(tag, "v0.5.0");
        assert_eq!(url, "https://github.com/0xec/ProviderDock/releases/tag/v0.5.0");
    }

    #[test]
    fn returns_none_for_malformed_feed() {
        assert!(parse_latest_release("<feed></feed>").is_none());
        assert!(parse_latest_release(
            "<feed><entry><id>x</id><updated>2026-12-16T14:49:53Z</updated></entry></feed>"
        )
        .is_none());
    }

    #[test]
    fn extracts_tag_from_link_and_compares_prereleases() {
        let xml = r#"<feed>
  <entry>
    <link rel="alternate" type="text/html" href="https://github.com/0xec/ProviderDock/releases/tag/v0.6.0-beta.1"/>
    <title>ProviderDock Spring Release</title>
  </entry>
</feed>"#;
        let (tag, url) = parse_latest_release(xml).expect("parse");
        assert_eq!(tag, "v0.6.0-beta.1");
        assert_eq!(
            url,
            "https://github.com/0xec/ProviderDock/releases/tag/v0.6.0-beta.1"
        );
        assert!(is_newer("v0.6.0-beta.1", "0.5.0"));
        assert!(is_newer("v0.6.0-beta.2", "0.6.0-beta.1"));
        assert!(!is_newer("v0.6.0-beta.1", "0.6.0-beta.2"));
        assert!(is_newer("v0.6.0", "0.6.0-beta.1"));
        assert!(!is_newer("v0.6.0-beta.1", "0.6.0"));
        assert!(is_valid_release_url(
            "https://github.com/0xec/ProviderDock/releases/tag/v0.6.0"
        ));
        assert!(!is_valid_release_url("https://evil.example/releases/tag/v0.6.0"));
        assert!(!is_valid_release_url(
            "http://github.com/0xec/ProviderDock/releases/tag/v0.6.0"
        ));
    }
}
