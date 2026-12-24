//! JSON-RPC 2.0 message shapes for the LSP wire.
//!
//! LSP uses the `jsonrpc` field with request ids that are numbers or
//! strings. Values stay generic (`serde_json::Value`) at this layer: the
//! bridge forwards frontend-supplied parameters and language-server
//! results without interpreting them, and typed consumers layer their
//! own decoding on top. A missing `params` member is normalized to
//! `null` so handlers never special-case absent fields.

use serde_json::{json, Value};

use crate::error::{LspError, LspResult};

/// JSON-RPC request identifier. The numeric/string distinction is part of
/// the wire format and must survive a round trip untouched.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum RequestId {
    Number(i64),
    Text(String),
}

impl RequestId {
    /// Stable map key that keeps the two id spaces disjoint.
    pub fn key(&self) -> String {
        match self {
            Self::Number(n) => format!("n:{n}"),
            Self::Text(s) => format!("s:{s}"),
        }
    }

    pub fn to_value(&self) -> Value {
        match self {
            Self::Number(n) => json!(n),
            Self::Text(s) => json!(s),
        }
    }

    pub fn from_value(value: &Value) -> LspResult<Self> {
        if let Some(n) = value.as_i64() {
            Ok(Self::Number(n))
        } else if let Some(s) = value.as_str() {
            Ok(Self::Text(s.to_string()))
        } else {
            Err(LspError::protocol(format!(
                "JSON-RPC id must be a number or string, got {value}"
            )))
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct RpcErrorBody {
    pub code: i64,
    pub message: String,
    pub data: Option<Value>,
}

/// One decoded wire message, classified by the presence of `id`/`method`.
#[derive(Debug, Clone, PartialEq)]
pub enum Message {
    Request {
        id: RequestId,
        method: String,
        params: Value,
    },
    Notification {
        method: String,
        params: Value,
    },
    Response {
        id: RequestId,
        outcome: Result<Value, RpcErrorBody>,
    },
}

fn params_of(map: &serde_json::Map<String, Value>) -> Value {
    map.get("params").cloned().unwrap_or(Value::Null)
}

/// Classify one raw message. A message with `method` and `id` is a
/// request (including server-to-client requests), `method` alone is a
/// notification, and `id` alone is a response.
pub fn parse_message(value: &Value) -> LspResult<Message> {
    let map = value.as_object().ok_or_else(|| {
        LspError::protocol(format!("LSP message must be a JSON object, got {value}"))
    })?;
    let method = map.get("method").and_then(Value::as_str);
    let id = match map.get("id") {
        Some(raw) => Some(RequestId::from_value(raw)?),
        None => None,
    };
    match (method, id) {
        (Some(method), Some(id)) => Ok(Message::Request {
            id,
            method: method.to_string(),
            params: params_of(map),
        }),
        (Some(method), None) => Ok(Message::Notification {
            method: method.to_string(),
            params: params_of(map),
        }),
        (None, Some(id)) => {
            if let Some(error) = map.get("error") {
                let code = error.get("code").and_then(Value::as_i64).unwrap_or(-32603);
                let message = error
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("unknown JSON-RPC error")
                    .to_string();
                let data = error.get("data").cloned();
                Ok(Message::Response {
                    id,
                    outcome: Err(RpcErrorBody {
                        code,
                        message,
                        data,
                    }),
                })
            } else {
                Ok(Message::Response {
                    id,
                    outcome: Ok(map.get("result").cloned().unwrap_or(Value::Null)),
                })
            }
        }
        (None, None) => Err(LspError::protocol(format!(
            "LSP message carries neither method nor id: {value}"
        ))),
    }
}

pub fn request_value(id: &RequestId, method: &str, params: &Value) -> Value {
    json!({"jsonrpc": "2.0", "id": id.to_value(), "method": method, "params": params})
}

pub fn notification_value(method: &str, params: &Value) -> Value {
    json!({"jsonrpc": "2.0", "method": method, "params": params})
}

pub fn response_value(id: &RequestId, result: &Value) -> Value {
    json!({"jsonrpc": "2.0", "id": id.to_value(), "result": result})
}

pub fn error_response_value(id: &RequestId, error: &RpcErrorBody) -> Value {
    let mut error_obj = json!({"code": error.code, "message": error.message});
    if let Some(data) = &error.data {
        error_obj["data"] = data.clone();
    }
    json!({"jsonrpc": "2.0", "id": id.to_value(), "error": error_obj})
}

/// Method-not-found error used when no server-request handler is
/// registered for an incoming server-to-client request.
pub fn method_not_found(method: &str) -> RpcErrorBody {
    RpcErrorBody {
        code: -32601,
        message: format!("method not handled by LSP client: {method}"),
        data: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_request_notification_and_response() {
        let request =
            parse_message(&json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}))
                .expect("request parses");
        assert!(matches!(request, Message::Request { .. }));

        let notification =
            parse_message(&json!({"jsonrpc":"2.0","method":"initialized"})).expect("notif parses");
        assert!(matches!(
            notification,
            Message::Notification {
                params: Value::Null,
                ..
            }
        ));

        let response = parse_message(&json!({"jsonrpc":"2.0","id":"abc","result":{"x":1}}))
            .expect("response parses");
        match response {
            Message::Response { id, outcome } => {
                assert_eq!(id, RequestId::Text("abc".to_string()));
                assert_eq!(outcome.expect("ok result"), json!({"x": 1}));
            }
            other => panic!("unexpected classification: {other:?}"),
        }
    }

    #[test]
    fn error_response_round_trips_code_and_message() {
        let parsed = parse_message(
            &json!({"jsonrpc":"2.0","id":9,"error":{"code":-32803,"message":"server cancelled"}}),
        )
        .expect("error response parses");
        match parsed {
            Message::Response {
                outcome: Err(e), ..
            } => {
                assert_eq!(e.code, -32803);
                assert_eq!(e.message, "server cancelled");
            }
            other => panic!("unexpected classification: {other:?}"),
        }
    }

    #[test]
    fn numeric_and_string_ids_do_not_collide() {
        assert_ne!(
            RequestId::Number(1).key(),
            RequestId::Text("1".to_string()).key()
        );
    }
}
