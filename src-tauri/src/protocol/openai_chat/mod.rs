//! openai_chat wire protocol codec.

mod request;
mod response;
mod stream;

pub use request::parse_data_uri_base64;

use crate::model::WireProtocol;
use crate::protocol::ir::{CanonicalRequest, CanonicalResponse};
use crate::protocol::{ProtocolCodec, ProtocolError, StreamDecoder, StreamEncoder};
use serde_json::Value;

pub struct OpenAiChatCodec;

impl ProtocolCodec for OpenAiChatCodec {
    fn protocol(&self) -> WireProtocol {
        WireProtocol::OpenAiChat
    }

    fn default_path(&self) -> &'static str {
        "/v1/chat/completions"
    }

    fn decode_request(&self, raw: &Value) -> Result<CanonicalRequest, ProtocolError> {
        request::decode_request(raw)
    }

    fn encode_request(&self, req: &CanonicalRequest) -> Result<Value, ProtocolError> {
        request::encode_request(req)
    }

    fn decode_response(&self, raw: &Value) -> Result<CanonicalResponse, ProtocolError> {
        response::decode_response(raw)
    }

    fn encode_response(&self, resp: &CanonicalResponse) -> Result<Value, ProtocolError> {
        response::encode_response(resp)
    }

    fn create_stream_decoder(&self, fallback_model: &str) -> Box<dyn StreamDecoder> {
        Box::new(stream::OpenAiChatStreamDecoder::new(fallback_model))
    }

    fn create_stream_encoder(&self, model: &str) -> Box<dyn StreamEncoder> {
        Box::new(stream::OpenAiChatStreamEncoder::new(model))
    }

    fn patch_passthrough_request(
        &self,
        raw: &mut Value,
        model_id: &str,
        _default_max_output_tokens: Option<i64>,
    ) -> bool {
        request::patch_passthrough_request(raw, model_id, _default_max_output_tokens)
    }

    fn encode_error(&self, status: u16, message: &str) -> Value {
        response::encode_error(status, message)
    }
}
