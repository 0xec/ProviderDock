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
        if incoming == WireProtocol::Gemini
            && !sub
                .endpoint
                .to_lowercase()
                .contains("generativelanguage.googleapis.com")
        {
            if sub.endpoint.to_lowercase().contains("anthropic") {
                WireProtocol::Anthropic
            } else {
                WireProtocol::OpenAiChat
            }
        } else if incoming == WireProtocol::Anthropic
            && !sub.endpoint.to_lowercase().contains("anthropic")
        {
            WireProtocol::OpenAiChat
        } else if incoming != WireProtocol::Anthropic
            && sub.endpoint.to_lowercase().contains("anthropic")
        {
            WireProtocol::Anthropic
        } else {
            incoming
        }
    }
}
