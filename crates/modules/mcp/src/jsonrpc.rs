//! JSON-RPC 2.0 messages as the MCP Streamable HTTP transport carries them:
//! one message per POST, never a batch.

use serde_json::{Value, json};

/// The JSON-RPC version every message names.
const VERSION: &str = "2.0";

/// Error codes (JSON-RPC 2.0 §5.1).
pub(crate) mod code {
    /// The body is not JSON.
    pub const PARSE_ERROR: i64 = -32_700;
    /// The JSON is not a JSON-RPC request (a batch among them).
    pub const INVALID_REQUEST: i64 = -32_600;
    /// No such method.
    pub const METHOD_NOT_FOUND: i64 = -32_601;
    /// The params do not fit the method (an unknown tool among them).
    pub const INVALID_PARAMS: i64 = -32_602;
    /// Something went wrong on our side.
    pub const INTERNAL_ERROR: i64 = -32_603;
}

/// A JSON-RPC error: its code and a short message for the agent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RpcError {
    pub(crate) code: i64,
    pub(crate) message: String,
}

impl RpcError {
    pub(crate) fn new(code: i64, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

/// One message from the client.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Message {
    /// A request: it gets an answer.
    Request {
        /// Its id (a string or a number), echoed in the answer.
        id: Value,
        /// The method.
        method: String,
        /// Its params: an object, or `None`.
        params: Option<Value>,
    },
    /// A notification (no id): accepted, never answered.
    Notification,
    /// A response to a request of ours (we send none): accepted, ignored.
    Response,
}

/// Read one message from a POST body. A refusal carries the request's id
/// when it has a valid one, so the client can match the error.
pub(crate) fn parse(body: &[u8]) -> Result<Message, (Value, RpcError)> {
    parse_message(body).map_err(|(id, error)| (id.unwrap_or(Value::Null), error))
}

fn parse_message(body: &[u8]) -> Result<Message, (Option<Value>, RpcError)> {
    let value: Value = serde_json::from_slice(body).map_err(|_| {
        (
            None,
            RpcError::new(code::PARSE_ERROR, "Parse error: the body is not JSON"),
        )
    })?;
    let invalid = |why: &str| {
        (
            None,
            RpcError::new(code::INVALID_REQUEST, format!("Invalid request: {why}")),
        )
    };
    let message = match value {
        Value::Array(_) => return Err(invalid("batches are not supported; send one message")),
        Value::Object(message) => message,
        _ => return Err(invalid("a message is a JSON object")),
    };
    if message.get("jsonrpc").and_then(Value::as_str) != Some(VERSION) {
        return Err(invalid("`jsonrpc` must be \"2.0\""));
    }
    let Some(method) = message.get("method") else {
        if message.contains_key("result") || message.contains_key("error") {
            return Ok(Message::Response);
        }
        return Err(invalid("a request names its `method`"));
    };
    let Some(method) = method.as_str() else {
        return Err(invalid("`method` must be a string"));
    };
    // The id, when it is one, names the request in a refusal of its params.
    let id = message
        .get("id")
        .filter(|id| id.is_string() || id.is_number())
        .cloned();
    let params = match message.get("params") {
        None => None,
        Some(params @ Value::Object(_)) => Some(params.clone()),
        Some(_) => {
            return Err((
                id,
                RpcError::new(
                    code::INVALID_PARAMS,
                    "Invalid params: `params` must be an object",
                ),
            ));
        }
    };
    match message.get("id") {
        None => Ok(Message::Notification),
        Some(id @ (Value::String(_) | Value::Number(_))) => Ok(Message::Request {
            id: id.clone(),
            method: method.to_owned(),
            params,
        }),
        Some(_) => Err(invalid("`id` must be a string or a number")),
    }
}

/// The answer to request `id`: its result, or its error.
pub(crate) fn reply(id: &Value, outcome: Result<Value, RpcError>) -> Value {
    match outcome {
        Ok(result) => json!({ "jsonrpc": VERSION, "id": id, "result": result }),
        Err(error) => failure(id, &error),
    }
}

/// An error answer to `id` (`null` when the request could not be read).
pub(crate) fn failure(id: &Value, error: &RpcError) -> Value {
    json!({
        "jsonrpc": VERSION,
        "id": id,
        "error": { "code": error.code, "message": error.message },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn code_of(body: &str) -> i64 {
        parse(body.as_bytes()).unwrap_err().1.code
    }

    #[test]
    fn a_request_has_a_method_and_a_string_or_number_id() {
        assert_eq!(
            parse(br#"{"jsonrpc":"2.0","id":7,"method":"tools/list"}"#).unwrap(),
            Message::Request {
                id: json!(7),
                method: "tools/list".to_owned(),
                params: None
            }
        );
        assert_eq!(
            parse(br#"{"jsonrpc":"2.0","id":"a","method":"tools/call","params":{"name":"x"}}"#)
                .unwrap(),
            Message::Request {
                id: json!("a"),
                method: "tools/call".to_owned(),
                params: Some(json!({"name": "x"}))
            }
        );
    }

    #[test]
    fn notifications_and_responses_are_accepted_unanswered() {
        assert_eq!(
            parse(br#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#).unwrap(),
            Message::Notification
        );
        assert_eq!(
            parse(br#"{"jsonrpc":"2.0","id":1,"result":{}}"#).unwrap(),
            Message::Response
        );
        assert_eq!(
            parse(br#"{"jsonrpc":"2.0","id":1,"error":{"code":1,"message":"x"}}"#).unwrap(),
            Message::Response
        );
    }

    #[test]
    fn what_is_not_one_request_is_refused_with_its_code() {
        assert_eq!(code_of("not json"), code::PARSE_ERROR);
        assert_eq!(code_of(""), code::PARSE_ERROR);
        assert_eq!(
            code_of(r#"[{"jsonrpc":"2.0","id":1,"method":"ping"}]"#),
            code::INVALID_REQUEST
        );
        assert_eq!(code_of(r#""ping""#), code::INVALID_REQUEST);
        assert_eq!(
            code_of(r#"{"id":1,"method":"ping"}"#),
            code::INVALID_REQUEST
        );
        assert_eq!(
            code_of(r#"{"jsonrpc":"1.0","id":1,"method":"ping"}"#),
            code::INVALID_REQUEST
        );
        assert_eq!(
            code_of(r#"{"jsonrpc":"2.0","id":null,"method":"ping"}"#),
            code::INVALID_REQUEST
        );
        assert_eq!(
            code_of(r#"{"jsonrpc":"2.0","id":{},"method":"ping"}"#),
            code::INVALID_REQUEST
        );
        assert_eq!(
            code_of(r#"{"jsonrpc":"2.0","id":1,"method":5}"#),
            code::INVALID_REQUEST
        );
        assert_eq!(
            code_of(r#"{"jsonrpc":"2.0","id":1}"#),
            code::INVALID_REQUEST
        );
        assert_eq!(
            code_of(r#"{"jsonrpc":"2.0","id":1,"method":"ping","params":[1]}"#),
            code::INVALID_PARAMS
        );
    }

    #[test]
    fn a_refusal_of_the_params_names_the_request() {
        let (id, error) =
            parse(br#"{"jsonrpc":"2.0","id":"x","method":"ping","params":[1]}"#).unwrap_err();
        assert_eq!((id, error.code), (json!("x"), code::INVALID_PARAMS));
        let (id, _) = parse(b"[]").unwrap_err();
        assert_eq!(id, Value::Null);
    }

    #[test]
    fn answers_echo_the_id() {
        assert_eq!(
            reply(&json!(3), Ok(json!({}))),
            json!({"jsonrpc": "2.0", "id": 3, "result": {}})
        );
        assert_eq!(
            reply(
                &json!("x"),
                Err(RpcError::new(code::METHOD_NOT_FOUND, "Method not found"))
            ),
            json!({"jsonrpc": "2.0", "id": "x",
                "error": {"code": -32_601, "message": "Method not found"}})
        );
    }
}
