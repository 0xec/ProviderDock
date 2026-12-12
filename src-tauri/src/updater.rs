use serde::{Deserialize, Serialize};
use tauri::Emitter;
use tauri::Manager;

const REPO_OWNER: &str = "0xec";
const REPO_NAME: &str = "ProviderDock";

#[derive(Debug, Deserialize)]
struct GithubRelease {
    tag_name: String,
    html_url: String,
}

#[derive(Debug, Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct UpdateInfo {
    pub current_version: String,
    pub latest_version: String,
    pub download_url: String,
    pub has_update: bool,
}

fn parse_version(tag: &str) -> Option<(u64, u64, u64)> {
    let cleaned = tag.trim_start_matches('v');
    let parts: Vec<&str> = cleaned.split('.').collect();
    if parts.len() < 3 {
        return None;
    }
    let major = parts[0].parse().ok()?;
    let minor = parts[1].parse().ok()?;
    let patch = parts[2].parse().ok()?;
    Some((major, minor, patch))
}

fn is_newer(latest: &str, current: &str) -> bool {
    match (parse_version(latest), parse_version(current)) {
        (Some(lv), Some(cv)) => lv > cv,
        _ => false,
    }
}

pub async fn check_latest_version(current_version: &str) -> Option<UpdateInfo> {
    let url = format!(
        "https://api.github.com/repos/{}/{}/releases/latest",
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

    let release: GithubRelease = resp.json().await.ok()?;
    let latest_tag = release.tag_name;

    Some(UpdateInfo {
        current_version: current_version.to_string(),
        latest_version: latest_tag.clone(),
        download_url: release.html_url,
        has_update: is_newer(&latest_tag, current_version),
    })
}

pub fn spawn_check(app: tauri::AppHandle) {
    tauri::async_runtime::spawn(async move {
        let current = app.package_info().version.to_string();
        tokio::time::sleep(std::time::Duration::from_secs(3)).await;
        if let Some(info) = check_latest_version(&current).await {
            if info.has_update {
                if let Some(win) = app.get_webview_window("main") {
                    let _ = win.emit("update-available", &info);
                }
            }
        }
    });
}