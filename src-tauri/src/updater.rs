use serde::Serialize;
use tauri::Emitter;
use tauri::Manager;

const REPO_OWNER: &str = "0xec";
const REPO_NAME: &str = "ProviderDock";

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

fn parse_version(tag: &str) -> Option<(u64, u64, u64, bool)> {
    let candidate = tag
        .split(|c: char| c.is_whitespace() || c == '(' || c == ')')
        .find_map(|tok| {
            let trimmed = tok.trim_start_matches(['v', 'V']);
            let mut parts = trimmed.split('.');
            let major = parts.next()?.parse::<u64>().ok()?;
            let minor = parts.next()?.parse::<u64>().ok()?;
            let patch_raw = parts.next()?;
            let (patch_str, is_prerelease) = match patch_raw.split_once('-') {
                Some((p, pre)) => (p, !pre.is_empty()),
                None => (patch_raw, false),
            };
            let patch = patch_str
                .split_once('+')
                .map(|(p, _)| p)
                .unwrap_or(patch_str)
                .parse::<u64>()
                .ok()?;
            Some((major, minor, patch, !is_prerelease))
        });
    candidate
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

    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(10))
        .build()
        .ok()?;

    let resp = client
        .get(&url)
        .header("User-Agent", "ProviderDock")
        .send()
        .await
        .ok()?;

    if !resp.status().is_success() {
        return None;
    }

    let body = resp.text().await.ok()?;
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
                let is_new = info.has_update && last_notified.as_deref() != Some(info.latest_version.as_str());
                if is_new {
                    last_notified = Some(info.latest_version.clone());
                    if let Some(win) = app.get_webview_window("main") {
                        let _ = win.emit("update-available", &info);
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
        assert!(is_newer("v0.6.0", "0.6.0-beta.1"));
        assert!(!is_newer("v0.6.0-beta.1", "0.6.0"));
    }
}
