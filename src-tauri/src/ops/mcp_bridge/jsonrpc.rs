//! JSON-RPC 2.0 message parsing, validation, and request-ID matching.

use super::registry::RegisteredRequest;
use serde_json::{json, Value};

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) enum RequestIdKey {
    String(String),
    Number(String),
}

impl RequestIdKey {
    pub(super) fn from_value(v: &Value) -> Option<Self> {
        match v {
            Value::String(s) => Some(Self::String(s.clone())),
            Value::Number(n) => Some(Self::Number(n.to_string())),
            _ => None,
        }
    }
}

#[derive(Clone, Debug)]
pub(super) enum InboundMessage {
    Request {
        id_key: RequestIdKey,
        id_value: Value,
        method: String,
        raw: Value,
    },
    Notification {
        method: String,
        raw: Value,
    },
    ClientResponse {
        raw: Value,
    },
}

impl InboundMessage {
    pub(super) fn is_initialize(&self) -> bool {
        matches!(self, Self::Request { method, .. } if method == "initialize")
    }

    pub(super) fn request_id(&self) -> Option<(&RequestIdKey, &Value)> {
        match self {
            Self::Request {
                id_key, id_value, ..
            } => Some((id_key, id_value)),
            _ => None,
        }
    }

    pub(super) fn raw_value(&self) -> &Value {
        match self {
            Self::Request { raw, .. }
            | Self::Notification { raw, .. }
            | Self::ClientResponse { raw } => raw,
        }
    }
}

pub(super) fn jsonrpc_error(id: Value, code: i64, message: impl Into<String>) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": {
            "code": code,
            "message": message.into(),
        }
    })
}

pub(super) fn is_valid_jsonrpc_object(val: &Value) -> bool {
    let Some(obj) = val.as_object() else {
        return false;
    };
    obj.get("jsonrpc").and_then(|v| v.as_str()) == Some("2.0")
}

pub(super) fn parse_jsonrpc_message(trimmed: &str) -> Result<InboundMessage, Value> {
    let val: Value = serde_json::from_str(trimmed)
        .map_err(|_| jsonrpc_error(Value::Null, -32700, "JSON 解析失败"))?;
    let Some(obj) = val.as_object() else {
        return Err(jsonrpc_error(
            Value::Null,
            -32600,
            "仅支持单个 JSON-RPC 2.0 对象",
        ));
    };

    let raw_id = obj.get("id");
    let valid_id = raw_id.and_then(|v| RequestIdKey::from_value(v).map(|k| (k, v.clone())));
    let reply_id = valid_id
        .as_ref()
        .map(|(_, v)| v.clone())
        .unwrap_or(Value::Null);

    if obj.get("jsonrpc").and_then(|v| v.as_str()) != Some("2.0") {
        return Err(jsonrpc_error(
            reply_id,
            -32600,
            "缺少或无效的 jsonrpc 版本字段",
        ));
    }

    if raw_id.is_some() && valid_id.is_none() {
        return Err(jsonrpc_error(
            Value::Null,
            -32600,
            "JSON-RPC id 必须为字符串或数字",
        ));
    }

    if let Some(method_val) = obj.get("method") {
        let Some(method) = method_val.as_str().map(str::trim).filter(|s| !s.is_empty()) else {
            return Err(jsonrpc_error(reply_id, -32600, "JSON-RPC method 非法"));
        };
        if let Some((id_key, id_value)) = valid_id {
            return Ok(InboundMessage::Request {
                id_key,
                id_value,
                method: method.to_string(),
                raw: val,
            });
        }
        return Ok(InboundMessage::Notification {
            method: method.to_string(),
            raw: val,
        });
    }

    if valid_id.is_some() && (obj.contains_key("result") || obj.contains_key("error")) {
        return Ok(InboundMessage::ClientResponse { raw: val });
    }

    Err(jsonrpc_error(reply_id, -32600, "无效的 JSON-RPC 2.0 消息"))
}

pub(super) fn extract_cancelled_request_id(val: &Value) -> Option<RequestIdKey> {
    let req_id = val.get("params")?.get("requestId")?;
    RequestIdKey::from_value(req_id)
}


pub(super) fn is_jsonrpc_response(val: &Value) -> bool {
    val.get("method").is_none() && (val.get("result").is_some() || val.get("error").is_some())
}

pub(super) fn response_matches_request(val: &Value, req: &RegisteredRequest) -> bool {
    if !is_jsonrpc_response(val) {
        return false;
    }
    let Some(resp_key) = val.get("id").and_then(RequestIdKey::from_value) else {
        return false;
    };
    let Some(req_key) = RequestIdKey::from_value(&req.id_value) else {
        return false;
    };
    resp_key == req_key
}

