//! Upstream request construction: ingress adjustments, protocol translation,
//! passthrough patching, and remote-image hydration.

use crate::agents::Agent;
use crate::gateway::remote_image;
use crate::gateway::router::RouteResolution;
use crate::model::{SubscriptionAccount, WireProtocol};
use crate::protocol::ir as effort_log;
use crate::protocol::{codec_for, ProtocolError};
use crate::providers::Provider;
use serde_json::Value;

pub(super) struct PreparedUpstream {
    pub out_body_bytes: Vec<u8>,
    pub upstream_suffix: String,
    pub incoming_protocol: WireProtocol,
    pub upstream_protocol: WireProtocol,
    pub needs_translation: bool,
    pub req_is_stream: bool,
}

/// Prepare the body sent upstream:
/// - Same protocol: lossless passthrough with minimal patching.
/// - Cross protocol: IncomingCodec -> CanonicalRequest IR -> UpstreamCodec.
#[allow(clippy::too_many_arguments)]
pub(super) async fn prepare(
    mut req_json: Value,
    raw_body: &[u8],
    agent: &dyn Agent,
    sub: &SubscriptionAccount,
    provider: &dyn Provider,
    route: &RouteResolution,
    model_id: &str,
    upstream_suffix: &str,
    incoming_protocol: WireProtocol,
    http_client: &reqwest::Client,
) -> Result<PreparedUpstream, ProtocolError> {
    let incoming_codec = codec_for(incoming_protocol);
    let upstream_protocol = provider.resolve_upstream_protocol(sub, incoming_protocol, model_id);
    let upstream_codec = codec_for(upstream_protocol);
    let needs_translation = incoming_protocol != upstream_protocol && req_json.is_object();

    let mut ingress_modified = false;
    if req_json.is_object() {
        let before = req_json.clone();
        agent.on_ingress_request(&mut req_json, incoming_protocol);
        ingress_modified = req_json != before;
    }

    let req_is_stream = req_json
        .get("stream")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let default_max_out = if route.model_spec.max_output_tokens_k > 0 {
        Some(route.model_spec.max_output_tokens_k as i64 * 1000)
    } else {
        None
    };

    let mut upstream_suffix = upstream_suffix.to_string();
    let mut out_body: Value = if needs_translation {
        let mut canonical = incoming_codec.decode_request(&req_json)?;
        if !model_id.is_empty() {
            canonical.model = model_id.to_string();
        }
        if canonical.max_output_tokens.is_none() {
            canonical.max_output_tokens = default_max_out;
        }
        let encoded = upstream_codec.encode_request(&canonical)?;
        upstream_suffix = upstream_codec.default_path().to_string();
        encoded
    } else if req_json.is_object()
        && (incoming_codec.patch_passthrough_request(&mut req_json, model_id, default_max_out)
            || ingress_modified)
    {
        req_json.clone()
    } else {
        serde_json::from_slice(raw_body).unwrap_or(Value::Null)
    };

    // Images referenced by URL (OpenAI `image_url`, Anthropic `source`) cannot reach many
    // upstreams: self-hosted model servers have no route to arbitrary hosts and Google Files
    // URIs need API-key auth. Inline the bytes here; unresolved references are logged, never
    // dropped quietly.
    let img_report =
        remote_image::hydrate_request_images(http_client, &mut out_body, Some(&sub.api_key)).await;
    if out_body.is_object() {
        let mut empty = vec![];
        remote_image::find_empty_image_parts(&out_body, &mut empty);
        if !empty.is_empty() {
            crate::logger::warn(
                "providerdock.gateway",
                &format!(
                    "Request carries image parts with no payload: {}",
                    empty.join("; ")
                ),
            );
        }
    }
    if img_report.inlined > 0 {
        crate::logger::info(
            "providerdock.gateway",
            &format!(
                "Inlined {} remote image(s) as base64 before forwarding",
                img_report.inlined
            ),
        );
    }
    for why in &img_report.unresolved {
        crate::logger::warn(
            "providerdock.gateway",
            &format!("Could not inline remote image: {why}"),
        );
    }

    // Serialize once for dispatch. If the body never parsed as JSON, forward the original bytes
    // rather than a lossy re-serialization.
    let out_body_bytes = if out_body.is_null() {
        raw_body.to_vec()
    } else {
        serde_json::to_vec(&out_body).unwrap_or_else(|_| raw_body.to_vec())
    };

    // Per-request "thinking effort in/out" line — a conversion can silently lose the effort
    // (Anthropic only takes `thinking.budget_tokens`).
    effort_log::log_effort_round(
        &effort_log::read_incoming(&req_json),
        &effort_log::read_outgoing(&out_body),
    );

    Ok(PreparedUpstream {
        out_body_bytes,
        upstream_suffix,
        incoming_protocol,
        upstream_protocol,
        needs_translation,
        req_is_stream,
    })
}
