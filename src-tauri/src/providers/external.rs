use crate::model::{ModelSpec, ProviderDescriptor};
use crate::providers::Provider;
use serde_json::Value;
use std::sync::Arc;

pub struct ExternalJsonProvider {
    desc: ProviderDescriptor,
}

impl Provider for ExternalJsonProvider {
    fn id(&self) -> &str {
        &self.desc.id
    }

    fn icon_file(&self) -> &str {
        "custom.svg"
    }

    fn descriptor(&self) -> ProviderDescriptor {
        self.desc.clone()
    }
}

/// Load user plugins from ~/.providerdock/plugins/providers/*.json.
pub fn load_external_providers() -> Vec<Arc<dyn Provider>> {
    let dir = crate::paths::providers_plugin_dir();
    let entries = match std::fs::read_dir(&dir) {
        Ok(e) => e,
        Err(_) => return vec![],
    };
    let mut out: Vec<Arc<dyn Provider>> = vec![];
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        if let Ok(meta) = std::fs::metadata(&path) {
            if meta.len() > 256 * 1024 {
                crate::logger::warn(
                    "providerdock.plugin",
                    &format!("外部 Provider 文件过大 (>256 KiB): {}", path.display()),
                );
                continue;
            }
        }
        let text = match std::fs::read_to_string(&path) {
            Ok(t) => t,
            Err(e) => {
                crate::logger::warn(
                    "providerdock.plugin",
                    &format!("无法读取外部 Provider {}: {}", path.display(), e),
                );
                continue;
            }
        };
        let obj: Value = match serde_json::from_str(&text) {
            Ok(v @ Value::Object(_)) => v,
            _ => {
                crate::logger::warn(
                    "providerdock.plugin",
                    &format!("外部 Provider JSON 无效: {}", path.display()),
                );
                continue;
            }
        };
        let id = obj
            .get("id")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        let name = obj
            .get("displayName")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        if id.is_empty()
            || name.is_empty()
            || !id
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        {
            crate::logger::warn(
                "providerdock.plugin",
                &format!("外部 Provider 缺少或非法 id/displayName: {}", path.display()),
            );
            continue;
        }
        let default_endpoint = obj
            .get("defaultEndpoint")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        if !default_endpoint.is_empty() {
            let valid = reqwest::Url::parse(&default_endpoint).is_ok_and(|u| {
                matches!(u.scheme(), "http" | "https")
                    && u.username().is_empty()
                    && u.password().is_none()
            });
            if !valid {
                crate::logger::warn(
                    "providerdock.plugin",
                    &format!("外部 Provider defaultEndpoint 非法: {}", path.display()),
                );
                continue;
            }
        }
        let mut protocols: Vec<String> = obj
            .get("protocols")
            .and_then(|v| v.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|v| v.as_str().map(|s| s.to_string()))
                    .collect()
            })
            .unwrap_or_default();
        if protocols.is_empty() {
            protocols.push("OpenAI".into());
        }
        let model_ids: Vec<String> = obj
            .get("models")
            .and_then(|v| v.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|v| v.as_str().map(|s| s.to_string()))
                    .collect()
            })
            .unwrap_or_default();
        let default_models = model_ids
            .iter()
            .map(|m| ModelSpec::new(m, 128, 16, &["text"], &[]))
            .collect();
        let quota_mode = match obj
            .get("quotaMode")
            .and_then(|v| v.as_str())
            .unwrap_or("balance")
        {
            "window" => "window",
            "none" => "none",
            _ => "balance",
        };
        crate::logger::info("providerdock.plugin", &format!("已加载外部 Provider: {}", id));
        out.push(Arc::new(ExternalJsonProvider {
            desc: ProviderDescriptor {
                id,
                display_name: name,
                icon_glyph: obj
                    .get("iconGlyph")
                    .and_then(|v| v.as_str())
                    .unwrap_or("◈")
                    .to_string(),
                supported_protocols: protocols,
                quota_mode: quota_mode.to_string(),
                default_endpoint,
                default_models,
            },
        }));
    }
    out
}
