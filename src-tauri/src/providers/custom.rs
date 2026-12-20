use crate::model::{ProviderDescriptor, SubscriptionAccount, WireProtocol};
use crate::providers::Provider;

pub struct CustomProvider;

impl Provider for CustomProvider {
    fn id(&self) -> &str {
        "custom"
    }

    fn icon_file(&self) -> &str {
        "custom.svg"
    }

    fn descriptor(&self) -> ProviderDescriptor {
        ProviderDescriptor {
            id: "custom".into(),
            display_name: "自定义 Provider".into(),
            icon_glyph: "⚙".into(),
            supported_protocols: vec![
                "OpenAI Chat".into(),
                "OpenAI Responses".into(),
                "Anthropic".into(),
            ],
            quota_mode: "none".into(),
            default_endpoint: String::new(),
            default_models: vec![],
        }
    }

    fn supported_protocols(&self) -> Vec<WireProtocol> {
        vec![
            WireProtocol::OpenAiChat,
            WireProtocol::OpenAiResponses,
            WireProtocol::Anthropic,
        ]
    }

    fn resolve_upstream_protocol(
        &self,
        sub: &SubscriptionAccount,
        incoming: WireProtocol,
        _model_id: &str,
    ) -> WireProtocol {
        if !sub.protocol.contains('/') {
            if let Some(configured) = WireProtocol::from_label(&sub.protocol) {
                return configured;
            }
        }
        let is_anthropic_ep = reqwest::Url::parse(sub.endpoint.trim())
            .ok()
            .is_some_and(|u| {
                u.host_str()
                    .is_some_and(|h| h.to_ascii_lowercase().contains("anthropic"))
                    || u.path().to_ascii_lowercase().contains("/anthropic")
            });
        if incoming == WireProtocol::Anthropic && !is_anthropic_ep {
            WireProtocol::OpenAiChat
        } else if incoming != WireProtocol::Anthropic && is_anthropic_ep {
            WireProtocol::Anthropic
        } else {
            incoming
        }
    }
}
